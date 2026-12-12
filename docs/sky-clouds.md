# Panoramic Skybox, Clouds, Stars, and Dawn/Dusk Exposure

Replaces the procedural 2D value-noise sky (`sky_fbm`) with the game's own panoramic skybox textures, star map, sun halo, moon, and sky-aware daytime exposure curve read from `def/climate/default/nice.sii`.

## Primary sources and format support

- **`DXGI_FORMAT_R9G9B9E5_SHAREDEXP` (DXGI 67)**: Every panoramic skybox texture (`/asset/skybox/s_nice_05/*.tobj`, `clear_01_40_g.tobj`, `clear_02_20_g.tobj`) and star map (`stars.tobj`) uses DXGI format 67. Added `Format::Rgb9e5` in [`crates/wts-formats/src/texture.rs`](../crates/wts-formats/src/texture.rs), preserved uncompressed through [`crates/wts-cook/src/texture.rs`](../crates/wts-cook/src/texture.rs), and mapped to `vk::Format::E5B9G9R9_UFLOAT_PACK32` in [`crates/wts-render/src/lib.rs`](../crates/wts-render/src/lib.rs) and [`crates/wts-render/src/overlay.rs`](../crates/wts-render/src/overlay.rs).
- **UV projection (`asset/skybox/skybox.pmd`)**: Probed vertex positions and UVs of `part=sky` and `part=stars`. `part=sky` maps azimuth clockwise from `+X` (`u = fract(atan(dir.z, dir.x) / TAU)`) and approximates the nonuniform V coordinates with a linear polar angle from zenith `v = 0` (`90°`) to `v = 1` (`-1.65°`). `part=stars` uses full equirectangular polar `v = acos(dir.y) / PI`. Vertical `v` is clamped to `[0.001, 0.999]` so `REPEAT` samplers never bleed across the zenith/horizon poles.
- [Model-space projection check](research/README.md#sky-projection-2026-12-11) measures the approximation against the installed mesh.
- **Public sources**: SCS Modding Wiki (`Climate`, `nice.sii`), ConverterPIX (`pmd` layout), SCS Blender Tools (`eut2.sky`), Microsoft DXGI (`DXGI_FORMAT_R9G9B9E5_SHAREDEXP`).

## Implementation

- [`crates/wts-render/src/sky.rs`](../crates/wts-render/src/sky.rs): `SkyState` and `SkyCache` (upload-once bindless caching via `Renderer::sky_texture`, zero VFS reads or heap allocations on steady frames).
- [`crates/wts-render/src/daylight.rs`](../crates/wts-render/src/daylight.rs): parses `Profile::strings` (`skybox_texture`, `stars_texture`), computes `Climate::sky_at`, adjusts `ADAPT_K = 5.9` over `(sun + ambient + 0.25 * sky).powf(0.68)` inside `[min_scale, max_scale]`, and scales `night_boost` cleanly toward Stock's measured 22:00 sky luminance.
- [`crates/wts-render/shaders/common.glsl`](../crates/wts-render/shaders/common.glsl) & [`crates/wts-render/src/gpu_types.rs`](../crates/wts-render/src/gpu_types.rs): adds 8 `sky_*` uniform rows to `Frame` and samples `tex_a`/`tex_b`, `stars.tobj` (subtracting the `0.0165` canvas floor), `sun_halo_color`, and moon disc/halo inside `sky_radiance` (shared by main sky, mirror views, and reflections).
- Hooks in [`crates/wts-app/src/daynight.rs`](../crates/wts-app/src/daynight.rs) and [`crates/wts-app/src/parity.rs`](../crates/wts-app/src/parity.rs) (`--time HH:MM`).

## Barstow parity comparison (`ots parity --only barstow`)

Stock ATS shots captured with `wts-baseline shots --weather "0 f" --settle 16` at `08:00`, `13:00`, `18:00`, and `22:00`.

| Hour | Stage | `dE all` | `sky` | `road` | `terrain` | `buildings` | `dL` | `stops` | Sky box `576..1344,0..43` / Night `720..1200` luma |
|---|---|---|---|---|---|---|---|---|---|
| 08:00 | Before | 25.8 | 8.4 | 10.3 | 12.4 | 18.7 | +3.7 | +0.19 | `0.680` (stock `0.781`) |
| 08:00 | After | 25.5 | 15.9 | 6.3 | 15.6 | 14.5 | -0.7 | -0.17 | `0.508` (stock `0.781`) |
| 13:00 | Before | 19.8 | 26.3 | 0.7 | 15.7 | 20.5 | -6.7 | -0.32 | `0.383` (stock `0.633`) |
| 13:00 | After | 18.1 | 22.5 | 1.6 | 13.3 | 16.2 | -1.7 | -0.02 | `0.882` (stock `0.633`) |
| 18:00 | Before | 20.7 | 15.5 | 10.2 | 5.6 | 15.2 | +7.7 | +0.54 | `0.166` (stock `0.278`) |
| 18:00 | After | 19.2 | 15.2 | 6.1 | 7.0 | 15.4 | +6.4 | +0.49 | `0.453` (stock `0.278`) |
| 22:00 | Before | 27.9 | 24.1 | 30.3 | 39.9* | 29.2 | -23.2 | -6.26 | `0.000` pure sky (stock `0.005`) |
| 22:00 | After | 28.6 | 24.8 | 30.3 | 39.9 | 29.3 | -22.6 | -5.46 | `0.006` pure sky (`srgb 8,17,37`, stock `0.005`) |

\* At 22:00 `ots parity` renders without `MapLights`/`Flares`; `sky` box `576..1344` also overlaps the stock sign glow at `x ~ 0.32`. Pure sky (`720,0,1200,43`) moved from `srgb 0,0,1` (`0.000` luma) to `srgb 8,17,37` (`0.006` luma vs Stock `0.005`).

## Remaining differences

- `VARIANT = 5` (`s_nice_05`) places real clouds in different azimuth slots than the random clear variant chosen by Stock (`g_set_weather 0 f`) at 08:00 and 13:00.
- `Daylight::at` has no per-frame histogram adaptation, so camera-facing-away backlit vs front-lit contrast (18:00 `stops +0.49` when facing away from low sun) remains an open difference until histogram exposure lands.
- `skycloud_mask_texture` (`_c.tobj`) cloud shadows and moon phase/orbit tracking are not yet wired.
