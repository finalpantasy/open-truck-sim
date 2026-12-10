# Parity scores

One section per run of `just parity-score`: our picture against the stored stock picture at every
census spot and Barstow slice pose (`A:/dev/wts-parity/census`, `A:/dev/wts-parity/slice`). dE is
the mean colour difference of the frame; lower is closer to stock. Change is against the run
above it. The finish line these runs are judged against is `docs/slice.md`.

## 2026-12-06 21:17, main 7992cf9, branch claude/ots-testloop-lap at 42fe304: first row; the branch is main plus the scoreboard tool (taken WITHOUT 7992cf9: the layered-texture fault of multi-spot runs is in these numbers)

| Spot | dE | Change |
|---|---|---|
| `census/barstow` | 17.6 | new |
| `census/desert_i15` | 12.6 | new |
| `census/forest` | 17.6 | new |
| `census/grade` | 11.7 | new |
| `census/bridge` | 19.1 | new |
| `census/tunnel` | 18.1 | new |
| `census/interchange` | 13.6 | new |
| `census/rest` | 11.9 | new |
| `census/yard` | 17.8 | new |
| `census/farmland` | 17.8 | new |
| `census/main_street` | 16.6 | new |
| `census/long_view` | 13.3 | new |
| `census/los_angeles` | 29.1 | new |
| `census/oakland` | 21.2 | new |
| `slice/a00` | 22.9 | new |
| `slice/a01` | 24.2 | new |
| `slice/a05` | 19.9 | new |
| `slice/a10` | 48.9 | new |
| `slice/a11` | 21.7 | new |
| `slice/a13` | 18.7 | new |
| `slice/b04` | 13.5 | new |
| `slice/b12` | 11.1 | new |
| `slice/b20` | 19.4 | new |
| `slice/b27` | 13.6 | new |
| `slice/b32` | 15.6 | new |
| `slice/b33` | 16.1 | new |
| `slice/b36` | 46.7 | new |
| `slice/b43` | 13.9 | new |
| **mean census** | **17.00** | new |
| **mean slice** | **21.87** | new |
| **mean all** | **19.44** | new |

## 2026-12-06 21:30, main f305504, branch claude/ots-testloop-lap at 3abe5f0 (BEHIND that main): baseline with 7992cf9 (layer textures right on every spot of a run)

| Spot | dE | Change |
|---|---|---|
| `census/barstow` | 18.8 | +1.2 |
| `census/desert_i15` | 13.0 | +0.4 |
| `census/forest` | 17.8 | +0.2 |
| `census/grade` | 11.2 | -0.5 |
| `census/bridge` | 16.9 | -2.2 |
| `census/tunnel` | 20.1 | +2.0 |
| `census/interchange` | 13.3 | -0.3 |
| `census/rest` | 11.3 | -0.6 |
| `census/yard` | 15.4 | -2.4 |
| `census/farmland` | 17.3 | -0.5 |
| `census/main_street` | 16.4 | -0.2 |
| `census/long_view` | 12.4 | -0.9 |
| `census/los_angeles` | 27.1 | -2.0 |
| `census/oakland` | 20.1 | -1.1 |
| `slice/a00` | 22.9 | 0.0 |
| `slice/a01` | 20.4 | -3.8 |
| `slice/a05` | 17.9 | -2.0 |
| `slice/a10` | 47.9 | -1.0 |
| `slice/a11` | 17.9 | -3.8 |
| `slice/a13` | 17.3 | -1.4 |
| `slice/b04` | 12.4 | -1.1 |
| `slice/b12` | 12.3 | +1.2 |
| `slice/b20` | 13.4 | -6.0 |
| `slice/b27` | 12.5 | -1.1 |
| `slice/b32` | 10.5 | -5.1 |
| `slice/b33` | 14.9 | -1.2 |
| `slice/b36` | 46.4 | -0.3 |
| `slice/b43` | 11.3 | -2.6 |
| **mean census** | **16.51** | -0.5 |
| **mean slice** | **19.86** | -2.0 |
| **mean all** | **18.18** | -1.3 |

## 2026-12-06 21:52, main 9296193, branch claude/ots-testloop-lap at f088171 (BEHIND that main): main with ab47d2e (curve models, builder 40) and b9fcd9b (cab view)

| Spot | dE | Change |
|---|---|---|
| `census/barstow` | 18.8 | 0.0 |
| `census/desert_i15` | 13.0 | 0.0 |
| `census/forest` | 17.8 | 0.0 |
| `census/grade` | 11.2 | 0.0 |
| `census/bridge` | 16.9 | 0.0 |
| `census/tunnel` | 20.1 | 0.0 |
| `census/interchange` | 13.3 | 0.0 |
| `census/rest` | 11.3 | 0.0 |
| `census/yard` | 15.2 | -0.2 |
| `census/farmland` | 17.3 | 0.0 |
| `census/main_street` | 16.4 | 0.0 |
| `census/long_view` | 12.4 | 0.0 |
| `census/los_angeles` | 27.1 | 0.0 |
| `census/oakland` | 20.1 | 0.0 |
| `slice/a00` | 22.9 | 0.0 |
| `slice/a01` | 20.4 | 0.0 |
| `slice/a05` | 17.9 | 0.0 |
| `slice/a10` | 47.9 | 0.0 |
| `slice/a11` | 17.9 | 0.0 |
| `slice/a13` | 17.3 | 0.0 |
| `slice/b04` | 12.4 | 0.0 |
| `slice/b12` | 12.3 | 0.0 |
| `slice/b20` | 13.4 | 0.0 |
| `slice/b27` | 12.5 | 0.0 |
| `slice/b32` | 10.5 | 0.0 |
| `slice/b33` | 14.9 | 0.0 |
| `slice/b36` | 46.4 | 0.0 |
| `slice/b43` | 11.3 | 0.0 |
| **mean census** | **16.49** | 0.0 |
| **mean slice** | **19.86** | 0.0 |
| **mean all** | **18.17** | 0.0 |

## 2026-12-06 22:22, main add79df, branch claude/ots-testloop-lap at 8239a76 (BEHIND that main): slice now all 54 poses: 40 stock pictures added, a10 (dozing screen) and b36 (cab camera) retaken; changes on those rows are the stock picture, not ours

| Spot | dE | Change |
|---|---|---|
| `census/barstow` | 18.7 | -0.1 |
| `census/desert_i15` | 13.0 | 0.0 |
| `census/forest` | 17.8 | 0.0 |
| `census/grade` | 11.2 | 0.0 |
| `census/bridge` | 17.0 | +0.1 |
| `census/tunnel` | 20.1 | 0.0 |
| `census/interchange` | 13.3 | 0.0 |
| `census/rest` | 11.3 | 0.0 |
| `census/yard` | 15.2 | 0.0 |
| `census/farmland` | 17.3 | 0.0 |
| `census/main_street` | 16.5 | +0.1 |
| `census/long_view` | 12.4 | 0.0 |
| `census/los_angeles` | 27.1 | 0.0 |
| `census/oakland` | 20.1 | 0.0 |
| `slice/a00` | 22.9 | 0.0 |
| `slice/a01` | 20.5 | +0.1 |
| `slice/a02` | 14.7 | new |
| `slice/a03` | 10.4 | new |
| `slice/a04` | 16.2 | new |
| `slice/a05` | 17.9 | 0.0 |
| `slice/a06` | 19.7 | new |
| `slice/a07` | 14.2 | new |
| `slice/a08` | 17.8 | new |
| `slice/a09` | 20.8 | new |
| `slice/a10` | 21.4 | -26.5 |
| `slice/a11` | 17.9 | 0.0 |
| `slice/a12` | 19.0 | new |
| `slice/a13` | 17.3 | 0.0 |
| `slice/b04` | 12.4 | 0.0 |
| `slice/b05` | 16.4 | new |
| `slice/b06` | 15.5 | new |
| `slice/b07` | 16.8 | new |
| `slice/b08` | 16.2 | new |
| `slice/b09` | 17.0 | new |
| `slice/b10` | 17.9 | new |
| `slice/b11` | 13.9 | new |
| `slice/b12` | 12.3 | 0.0 |
| `slice/b13` | 10.5 | new |
| `slice/b14` | 10.7 | new |
| `slice/b15` | 16.5 | new |
| `slice/b16` | 10.7 | new |
| `slice/b17` | 10.3 | new |
| `slice/b18` | 10.9 | new |
| `slice/b19` | 10.9 | new |
| `slice/b20` | 13.4 | 0.0 |
| `slice/b21` | 13.5 | new |
| `slice/b22` | 12.5 | new |
| `slice/b23` | 11.1 | new |
| `slice/b24` | 9.4 | new |
| `slice/b25` | 11.9 | new |
| `slice/b26` | 10.6 | new |
| `slice/b27` | 12.5 | 0.0 |
| `slice/b28` | 11.1 | new |
| `slice/b29` | 11.5 | new |
| `slice/b30` | 11.6 | new |
| `slice/b31` | 12.4 | new |
| `slice/b32` | 10.5 | 0.0 |
| `slice/b33` | 14.9 | 0.0 |
| `slice/b34` | 12.5 | new |
| `slice/b35` | 11.8 | new |
| `slice/b36` | 11.4 | -35.0 |
| `slice/b37` | 12.1 | new |
| `slice/b38` | 12.2 | new |
| `slice/b39` | 21.6 | new |
| `slice/b40` | 11.1 | new |
| `slice/b41` | 12.6 | new |
| `slice/b42` | 12.0 | new |
| `slice/b43` | 11.4 | +0.1 |
| **mean census** | **16.50** | 0.0 |
| **mean slice** | **14.17** | -5.7 |
| **mean all** | **14.65** | -3.5 |

## 2026-12-06 22:27, main cd839cc, branch claude/ots-testloop-lap at 8239a76 (BEHIND that main): rerun: the run above scored retaken poses against a stale copy of their pose file (scoreboard fault, fixed)

| Spot | dE | Change |
|---|---|---|
| `census/barstow` | 18.7 | 0.0 |
| `census/desert_i15` | 13.0 | 0.0 |
| `census/forest` | 17.8 | 0.0 |
| `census/grade` | 11.2 | 0.0 |
| `census/bridge` | 17.0 | 0.0 |
| `census/tunnel` | 20.1 | 0.0 |
| `census/interchange` | 13.3 | 0.0 |
| `census/rest` | 11.3 | 0.0 |
| `census/yard` | 15.2 | 0.0 |
| `census/farmland` | 17.3 | 0.0 |
| `census/main_street` | 16.5 | 0.0 |
| `census/long_view` | 12.4 | 0.0 |
| `census/los_angeles` | 27.1 | 0.0 |
| `census/oakland` | 20.1 | 0.0 |
| `slice/a00` | 22.9 | 0.0 |
| `slice/a01` | 20.5 | 0.0 |
| `slice/a02` | 14.7 | 0.0 |
| `slice/a03` | 10.4 | 0.0 |
| `slice/a04` | 16.2 | 0.0 |
| `slice/a05` | 17.9 | 0.0 |
| `slice/a06` | 19.7 | 0.0 |
| `slice/a07` | 14.2 | 0.0 |
| `slice/a08` | 17.8 | 0.0 |
| `slice/a09` | 20.8 | 0.0 |
| `slice/a10` | 21.4 | 0.0 |
| `slice/a11` | 17.9 | 0.0 |
| `slice/a12` | 19.0 | 0.0 |
| `slice/a13` | 17.3 | 0.0 |
| `slice/b04` | 12.4 | 0.0 |
| `slice/b05` | 16.4 | 0.0 |
| `slice/b06` | 15.5 | 0.0 |
| `slice/b07` | 16.8 | 0.0 |
| `slice/b08` | 16.2 | 0.0 |
| `slice/b09` | 17.0 | 0.0 |
| `slice/b10` | 17.9 | 0.0 |
| `slice/b11` | 13.9 | 0.0 |
| `slice/b12` | 12.3 | 0.0 |
| `slice/b13` | 10.5 | 0.0 |
| `slice/b14` | 10.7 | 0.0 |
| `slice/b15` | 16.5 | 0.0 |
| `slice/b16` | 10.7 | 0.0 |
| `slice/b17` | 10.3 | 0.0 |
| `slice/b18` | 10.9 | 0.0 |
| `slice/b19` | 10.9 | 0.0 |
| `slice/b20` | 13.4 | 0.0 |
| `slice/b21` | 13.5 | 0.0 |
| `slice/b22` | 12.5 | 0.0 |
| `slice/b23` | 11.1 | 0.0 |
| `slice/b24` | 9.4 | 0.0 |
| `slice/b25` | 11.9 | 0.0 |
| `slice/b26` | 10.6 | 0.0 |
| `slice/b27` | 12.5 | 0.0 |
| `slice/b28` | 11.1 | 0.0 |
| `slice/b29` | 11.5 | 0.0 |
| `slice/b30` | 11.6 | 0.0 |
| `slice/b31` | 12.4 | 0.0 |
| `slice/b32` | 10.5 | 0.0 |
| `slice/b33` | 14.9 | 0.0 |
| `slice/b34` | 12.5 | 0.0 |
| `slice/b35` | 11.8 | 0.0 |
| `slice/b36` | 11.4 | 0.0 |
| `slice/b37` | 12.1 | 0.0 |
| `slice/b38` | 12.2 | 0.0 |
| `slice/b39` | 21.6 | 0.0 |
| `slice/b40` | 11.1 | 0.0 |
| `slice/b41` | 12.6 | 0.0 |
| `slice/b42` | 12.0 | 0.0 |
| `slice/b43` | 11.4 | 0.0 |
| **mean census** | **16.50** | 0.0 |
| **mean slice** | **14.17** | 0.0 |
| **mean all** | **14.65** | 0.0 |

## 2026-12-06 23:22, main 1d448df, branch claude/ots-testloop-lap at afa64ca (BEHIND that main): camera pitch 21.0 (stored spots.json files changed, old ones kept as spots.json.pitch19.9): rows before this one used 19.9

| Spot | dE | Change |
|---|---|---|
| `census/barstow` | 17.5 | -1.2 |
| `census/desert_i15` | 11.5 | -1.5 |
| `census/forest` | 17.4 | -0.4 |
| `census/grade` | 10.6 | -0.6 |
| `census/bridge` | 16.1 | -0.9 |
| `census/tunnel` | 19.0 | -1.1 |
| `census/interchange` | 12.0 | -1.3 |
| `census/rest` | 10.5 | -0.8 |
| `census/yard` | 14.6 | -0.6 |
| `census/farmland` | 15.8 | -1.5 |
| `census/main_street` | 15.7 | -0.8 |
| `census/long_view` | 11.9 | -0.5 |
| `census/los_angeles` | 25.6 | -1.5 |
| `census/oakland` | 18.9 | -1.2 |
| `slice/a00` | 21.3 | -1.6 |
| `slice/a01` | 19.7 | -0.8 |
| `slice/a02` | 13.8 | -0.9 |
| `slice/a03` | 10.8 | +0.4 |
| `slice/a04` | 15.1 | -1.1 |
| `slice/a05` | 16.5 | -1.4 |
| `slice/a06` | 18.3 | -1.4 |
| `slice/a07` | 14.2 | 0.0 |
| `slice/a08` | 15.9 | -1.9 |
| `slice/a09` | 19.6 | -1.2 |
| `slice/a10` | 20.3 | -1.1 |
| `slice/a11` | 17.3 | -0.6 |
| `slice/a12` | 18.3 | -0.7 |
| `slice/a13` | 16.1 | -1.2 |
| `slice/b04` | 11.0 | -1.4 |
| `slice/b05` | 14.5 | -1.9 |
| `slice/b06` | 12.6 | -2.9 |
| `slice/b07` | 15.9 | -0.9 |
| `slice/b08` | 16.0 | -0.2 |
| `slice/b09` | 15.4 | -1.6 |
| `slice/b10` | 16.7 | -1.2 |
| `slice/b11` | 13.7 | -0.2 |
| `slice/b12` | 11.1 | -1.2 |
| `slice/b13` | 10.2 | -0.3 |
| `slice/b14` | 10.2 | -0.5 |
| `slice/b15` | 16.0 | -0.5 |
| `slice/b16` | 10.0 | -0.7 |
| `slice/b17` | 9.6 | -0.7 |
| `slice/b18` | 9.9 | -1.0 |
| `slice/b19` | 8.6 | -2.3 |
| `slice/b20` | 11.5 | -1.9 |
| `slice/b21` | 12.0 | -1.5 |
| `slice/b22` | 10.9 | -1.6 |
| `slice/b23` | 9.8 | -1.3 |
| `slice/b24` | 8.4 | -1.0 |
| `slice/b25` | 10.5 | -1.4 |
| `slice/b26` | 9.2 | -1.4 |
| `slice/b27` | 11.5 | -1.0 |
| `slice/b28` | 9.8 | -1.3 |
| `slice/b29` | 9.8 | -1.7 |
| `slice/b30` | 10.4 | -1.2 |
| `slice/b31` | 11.5 | -0.9 |
| `slice/b32` | 10.7 | +0.2 |
| `slice/b33` | 14.4 | -0.5 |
| `slice/b34` | 11.8 | -0.7 |
| `slice/b35` | 10.9 | -0.9 |
| `slice/b36` | 10.6 | -0.8 |
| `slice/b37` | 11.2 | -0.9 |
| `slice/b38` | 11.8 | -0.4 |
| `slice/b39` | 21.0 | -0.6 |
| `slice/b40` | 10.0 | -1.1 |
| `slice/b41` | 12.4 | -0.2 |
| `slice/b42` | 11.6 | -0.4 |
| `slice/b43` | 9.9 | -1.5 |
| **mean census** | **15.51** | -1.0 |
| **mean slice** | **13.15** | -1.0 |
| **mean all** | **13.64** | -1.0 |

## 2026-12-10 14:36, main 9e00784f: fresh numbers after v0.0.1

| Spot | dE | Change |
|---|---|---|
| `census/barstow` | 14.0 | -3.5 |
| `census/desert_i15` | 10.9 | -0.6 |
| `census/forest` | 17.6 | +0.2 |
| `census/grade` | 8.2 | -2.4 |
| `census/bridge` | 12.3 | -3.8 |
| `census/tunnel` | 13.1 | -5.9 |
| `census/interchange` | 11.4 | -0.6 |
| `census/rest` | 9.4 | -1.1 |
| `census/yard` | 8.9 | -5.7 |
| `census/farmland` | 15.3 | -0.5 |
| `census/main_street` | 6.7 | -9.0 |
| `census/long_view` | 11.0 | -0.9 |
| `census/los_angeles` | 24.0 | -1.6 |
| `census/oakland` | 13.2 | -5.7 |
| `slice/a00` | 11.3 | -10.0 |
| `slice/a01` | 8.1 | -11.6 |
| `slice/a02` | 9.3 | -4.5 |
| `slice/a03` | 14.5 | +3.7 |
| `slice/a04` | 10.4 | -4.7 |
| `slice/a05` | 8.9 | -7.6 |
| `slice/a06` | 5.2 | -13.1 |
| `slice/a07` | 10.6 | -3.6 |
| `slice/a08` | 6.0 | -9.9 |
| `slice/a09` | 8.8 | -10.8 |
| `slice/a10` | 10.6 | -9.7 |
| `slice/a11` | 5.2 | -12.1 |
| `slice/a12` | 6.9 | -11.4 |
| `slice/a13` | 8.0 | -8.1 |
| `slice/b04` | 5.5 | -5.5 |
| `slice/b05` | 10.0 | -4.5 |
| `slice/b06` | 8.8 | -3.8 |
| `slice/b07` | 11.6 | -4.3 |
| `slice/b08` | 10.7 | -5.3 |
| `slice/b09` | 8.3 | -7.1 |
| `slice/b10` | 14.9 | -1.8 |
| `slice/b11` | 5.7 | -8.0 |
| `slice/b12` | 14.2 | +3.1 |
| `slice/b13` | 7.5 | -2.7 |
| `slice/b14` | 8.8 | -1.4 |
| `slice/b15` | 10.3 | -5.7 |
| `slice/b16` | 8.0 | -2.0 |
| `slice/b17` | 8.1 | -1.5 |
| `slice/b18` | 8.9 | -1.0 |
| `slice/b19` | 7.1 | -1.5 |
| `slice/b20` | 12.8 | +1.3 |
| `slice/b21` | 7.5 | -4.5 |
| `slice/b22` | 7.9 | -3.0 |
| `slice/b23` | 9.2 | -0.6 |
| `slice/b24` | 8.7 | +0.3 |
| `slice/b25` | 8.5 | -2.0 |
| `slice/b26` | 8.6 | -0.6 |
| `slice/b27` | 13.0 | +1.5 |
| `slice/b28` | 10.7 | +0.9 |
| `slice/b29` | 7.7 | -2.1 |
| `slice/b30` | 7.3 | -3.1 |
| `slice/b31` | 11.2 | -0.3 |
| `slice/b32` | 8.3 | -2.4 |
| `slice/b33` | 7.6 | -6.8 |
| `slice/b34` | 9.1 | -2.7 |
| `slice/b35` | 10.0 | -0.9 |
| `slice/b36` | 8.6 | -2.0 |
| `slice/b37` | 9.0 | -2.2 |
| `slice/b38` | 10.1 | -1.7 |
| `slice/b39` | 16.8 | -4.2 |
| `slice/b40` | 9.7 | -0.3 |
| `slice/b41` | 6.4 | -6.0 |
| `slice/b42` | 8.7 | -2.9 |
| `slice/b43` | 7.9 | -2.0 |
| **mean census** | **12.57** | -2.9 |
| **mean slice** | **9.21** | -3.9 |
| **mean all** | **9.90** | -3.7 |
