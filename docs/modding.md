# Modding: what Open Truck Sim reads, and `ots mods`

Sources (public): SCS modding wiki pages "Mod manager" and "Game file system".

## Package kinds we read
- `.scs` HashFS v2 archive and `.zip` (stored or deflate, no zip64) in the home's `mod/` folder, and loose folders there.
  Each needs a `manifest.sii` with a `mod_package` unit (name, author, version, categories, icon, description file).
  Code: `crates/wts-formats/src/modpack.rs`, used by the Mods screen.
- A loose folder in front of the game archives: `ots --map-mod DIR` (env `OTS_MOD`), see `docs/testmap.md`.
  This is the only mod content mounted into the running world today.

## Not supported yet
- Mounting `.scs`/`.zip` mods from the Mods screen into the world (the screen lists and activates them; the
  `Vfs` does not mount them). The load-order rule below is therefore the planned rule, not a game-verified one.
- Mod-defined overrides of a single unit inside a file the game loads (def merge rules), zip64, encrypted zips.
- Hot reload of defs.

## Load-order rule
Source: `A:/dev/wts-re/specs/mod-loading.md` (rules 2.1, 2.3, 3.4, 4, 5.1, 6.1-6.4, 6.9; still INCOMPLETE).
The `active_mods[]` list of `profile.sii` is walked from the first entry. The first mounted mod gets priority 1001, each
next one the previous plus 1; the highest priority wins, so the LAST entry wins a conflict. Entries are `package|display`
(split at the first `|`; empty and repeated names are dropped). Entries not installed, or incompatible (`compatible_versions[]`
no pattern matches the game version, `N.M.*` allowed; or a `dlc_dependencies[]` DLC missing), are skipped and shown as not
mounted with the reason. With no profile list every package mounts in name order, `user_map` last. A `.scs` or `.zip` beats a
folder of the same name. A package with no manifest uses its package name, empty version and author. Only the first 2
`category[]` entries count, unknown ones are dropped, `other` when none are valid; the description must be `.txt`.
Workshop package names are `mod_workshop_package.` plus 16 uppercase hex digits (`modpack::workshop_package_name`).
Mods mount over the base archives (whether all stock devices sit below 1001 is open rule M-3). Base archives keep the order
of `Vfs::archive_names`. Paths compare case-sensitively, as the archives hash them. `Vfs::mount_dir` already puts the newest
mount first, the same direction, so the report and the loose-folder mount agree (test `winner_agrees_with_vfs`).

## `ots mods --home PATH [--profile NAME] [--game-version V] [--json | --tsv] [--all] [--no-base]`
`PATH` holds `mod/` and `profiles/`. The order comes from the first profile with `active_mods` (or `--profile`), else
every package in `mod/` by name. The report shows:
- the mount order with file counts;
- every file path in more than one source, and which source wins;
- every def unit (`unit_type : name`, in `def/**/*.sii`) defined in more than one live file, with the winner.
  A file hidden whole by a higher source is not live, so its units are not listed twice; the file row covers them.
By default only conflicts involving a mod are shown (`--all` adds base against base). `--tsv` and `--json` are sorted
and repeatable. HashFS mods are listed by walking directory listings, so files not reachable from the root are missed.
Report only: it changes nothing the game mounts. Tests: `cargo test -p wts-formats mod_conflicts`.

## Example pack and how to make a mod
The example is two loose packs in a home folder `mod/`. They are written by the test
`crates/wts-app/tests/mods_example.rs` (`.sii` files are not kept in the repo), so you can copy the text below.
All names are made up.

`mod/ots_example_a/manifest.sii` (B is the same with `OTS Example B (wins over A)` and `ots_example_b.txt`):
```
SiiNunit
{
mod_package : .package_name
{
 package_version: "1.0"
 display_name: "OTS Example A (def override)"
 author: "Open Truck Sim examples"
 category[]: "other"
 mp_mod_optional: false
 description_file: "ots_example_a.txt"
}
}
```
`mod/ots_example_a/def/ots_example/tuning.sii` (A also defines a unit only it has):
```
SiiNunit
{
ots_example_tuning : tuning_demo
{
 traffic_density: 1.0
 note: "from pack A"
}
ots_example_tuning : only_in_a
{
 note: "no conflict"
}
}
```
`mod/ots_example_b/def/ots_example/tuning_b.sii` redefines the same unit in a file of its own:
```
SiiNunit
{
ots_example_tuning : tuning_demo
{
 traffic_density: 0.5
 note: "from pack B"
}
}
```
Each pack ships its own description file (`ots_example_a.txt`, `ots_example_b.txt`); a shared name such as
`description.txt` in both would report a file conflict.

Make a mod:
1. Make a folder `mod/<package_name>/` (or zip it, stored or deflate, with the manifest at the zip root).
2. Add `manifest.sii` with a `mod_package` unit: `package_version`, `display_name`, `author`, `category[]`,
   `description_file` (a `.txt` next to it). Put files under the same paths the game uses (`def/...`, `material/...`).
3. To override a whole file, ship a file at the same path; the later mod wins (a file conflict row). To override one
   unit, ship it in a file at a different path: units are compared across live files, so a file hidden by the same
   path in a higher mod is not read (a unit conflict row).

Check it:
```
ots mods --home <your home> --no-base            # mod against mod only
ots mods --home <your home> --no-base --tsv      # sorted, scriptable
ots mods --home <your home> --game <game dir>    # also against the base archives
```
Expected for the example: `ots_example_b` (priority 1002) above `ots_example_a` (1001); no file rows; one unit row,
`ots_example_tuning : tuning_demo`, winner `ots_example_b` (`tuning_b.sii`) over `ots_example_a` (`tuning.sii`);
`only_in_a` is not listed. Test: `cargo test -p wts-app --test mods_example`.

## What `ots mods` cannot do yet (as of this page)
- It is a report only: it loads and orders the packs but mounts nothing in the running world, so the example
  changes no game value. Only `ots --map-mod DIR` mounts a loose folder.
- No def merge: the traffic-density preset is a sample unit; no OTS code reads `traffic_density` from a mod.
  Wiring a def override into the traffic parameters needs the mount (above) and a def reader in `wts-traffic`.
