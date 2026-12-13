# Mirrors

The truck's two mirrors show the world behind it in `ots play`, from the seat and from the
chase camera. Code: `crates/wts-app/src/mirrors.rs` (finds the glass, sets the views) and
`crates/wts-render/src/mirrors.rs` (draws them). `OTS_MIRRORS=0` turns the feature off.

## What the game files give

- Mirror glass is marked by its base texture, not by an effect: `/material/environment/close_mirror_reflection.tobj`
  for the mirror on the driver's side and `far_mirror_reflection.tobj` for the other one. Both
  materials are plain `eut2.dif.lum`. Source: the truck's own material files, read at load. The
  SCS modding wiki has no page on mirrors.
- On the Kenworth W900 only the seat model (`mirror_01_int`) has that glass, one face of 50
  vertices per side, each covering the texture once. The outside model's glass is a grey
  `eut2.dif.spec` material, so stock shows no live mirror from the outside cameras.
- The outside mirror model carries four locators. `cam_d` and `cam_p` sit at the glass and look
  behind the truck, 20 degrees outward, level. `cam_m_d` and `cam_m_p` sit on the glass and face
  20 and 30 degrees inward. We use the first pair as the mirror cameras and do not use the second.
- Stock config on this PC: `r_mirror_view_distance 80`, `r_mirror_group 3`, `r_mirror_scale_x/y 1`.

## How it is drawn

1. At load, materials with a mirror texture get flag bit 256 (`MAT_MIRROR`) and the kind in
   `Material::k[1]` bit 0. Their placeholder texture is not loaded.
2. The seat model's glass goes on its own instance, so it stays drawn in the chase view, 4 mm
   in front of the outside model's grey glass.
3. Each frame the app hands the renderer up to four views (`Renderer::set_mirrors`). A view
   whose glass is outside the camera's picture is skipped that frame.
4. The one cull pass also tests every object against each mirror view (own eye, 80 m, own LOD
   and small-object cut) and fills three short command buckets per view (opaque, cut-out,
   blended; 4,096 commands each, against a measured peak of 200 at Barstow and 144 in Los Angeles;
   a scripted run fails when a bucket fills). No second cull pass, no extra buffers per frame.
5. The views are drawn with the camera's own pipelines into one 512 x 768 sheet (256 x 512 per
   mirror), before the main pass. The sheet sits in the last slot of the texture array.
6. A glass fragment looks up its view's part of the sheet through its own texture coordinates,
   left and right swapped.
7. From the seat, the cab's outside parts are drawn in the mirror views only, and the inside
   parts not in them (`Renderer::set_dynamic_seen`).

Nothing is allocated per frame; the sheet and buckets are made once.

The round lower glasses (`close_s_` and `far_s_mirror_reflection.tobj`, slots 1 and 3 of specs/mirror-cameras.md) have their own views: the
`cam_ds` and `cam_ps` locators when the model has them (else a fit to the glass), the slot data's 90 x 90 degrees (R28; the main glass 30 x 56.37), drawn on the lower part of a 512 x 768 sheet (main glass 256 x 512 above, round glass
256 x 256). Seat: slots 0, 1, 2 are drawn every frame, on screen or not (R32, R33); slot 3 only under `r_mirror_group` 3 and only while its glass is in view; the chase view keeps live glass (owner asked). `MAX_MIRRORS` is 5: four views and the vehicle cube's slot. Mirror measured on the W900: +0.11 ms of GPU a frame with one round glass in view.

## Cost

Scripted drive, `ots play --spot barstow --script --hidden --mute`, 1920 x 1080, GPU shared with other sessions,
same build with `OTS_MIRRORS=0` and without:

| Run | Frame time line | GPU a frame |
|---|---|---|
| 60 s, mirrors off, quietest of four | mean 3.65 ms (274 fps), median 3.44, 99th 6.20 | 2.39 ms |
| 60 s, mirrors off, the other three | mean 4.65, 4.69, 5.33 ms | 2.86, 2.90, 3.25 ms |
| 60 s, mirrors on (`just drive-check`, PLAY PASS) | mean 4.46 ms (224 fps), median 3.52 | 3.01 ms |
| 25 s pair, glass drawn, views off (`OTS_MIRROR_VIEWS=0`) | mean 3.60 ms | 1.90 ms |
| 25 s pair, views on | mean 3.50 ms | 2.16 ms |

The mirrors cost about 0.25 ms of GPU time a frame in the quiet pair. The frame-time means
do not resolve it: other sessions used the GPU during every run, and means ranged from 3.5 to
37 ms with no change to the mirrors. Pairs taken under load showed up to 1.5 ms. A rerun on
a quiet PC is owed.

In the drive the mirrors add 367 draws and 445,098 triangles a frame, with 1.8 of 2 views
drawn on average. The truck has no LODs, so each view redraws about 117,000 of its triangles.
The mirror pass's own GPU stamp reads 0.062 ms; the rest of the cost shows up in the opaque stamp.


## Not checked against stock, and known gaps

- The picture's angle (56 x 71 degrees) is not in the files we read. It was set by eye so the
  truck's side fills about the same strip of the mirror as in one stock picture of another cab.
  `OTS_MIRROR_FOV=H,V` changes it for a test.
- That the game uses `cam_d` and `cam_p` this way is our reading of the locators. A truck
  without them gets views fitted from the driver's eye by reflection (`OTS_MIRROR_CAMS=fit`
  forces that); on the W900 the fitted view is narrow and shows mostly the air cleaner.
- Sun shadows appear in a mirror only where the camera's shadow cascades reach.
- The sheet has no mip levels and no anti-aliasing; edges in the mirror shimmer when moving.
- Mirror glass seen inside a mirror is dark grey.
- Stock shows no live mirror from outside; ours does. That is an extra, asked for in the brief.
- No trailer was coupled in the test runs. Only the W900 was tried; ETS2 trucks and
  right-hand-drive cabs were not.
- No same-spot stock picture of a mirror was taken, so what each mirror shows was checked for
  orientation and content, not pixel for pixel.

## Pictures

`run/mirrors-shots/`: `cab.png` (seat), `cab-left.png` and `cab-right.png` (seat camera turned
to each mirror with `OTS_MIRROR_LOOK`), `chase-left.png` (chase camera, `--orbit 20`).
