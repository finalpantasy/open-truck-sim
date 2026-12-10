//! `ots mods --home PATH [--profile NAME] [--json | --tsv] [--all] [--no-base] [--game-version V]`: the mod load-order and
//! conflict report ([`wts_formats::mod_conflicts`]). Report only; it mounts nothing.
//!
//! The home is the folder holding `mod/` and `profiles/` (SCS modding wiki, "Mod manager"). The order
//! is the profile's `active_mods` (first profile with any, or `--profile`); with none, every package in
//! `mod/` in name order. `--all` also lists conflicts between base archives; `--no-base` skips the game
//! archives (faster, mod against mod only).

use std::path::Path;

use anyhow::{Result, bail};
use wts_formats::mod_conflicts;
use wts_formats::vfs::Vfs;
use wts_save::profile::Profile;

use crate::{Common, take};

pub fn mods(c: &Common, mut args: Vec<String>) -> Result<()> {
    let Some(home) = take(&mut args, "--home") else { bail!("usage: ots mods --home PATH [--profile NAME] [--json | --tsv] [--all] [--no-base] [--game-version V]") };
    let want = take(&mut args, "--profile");
    let flag = |args: &mut Vec<String>, n: &str| args.iter().position(|a| a == n).map(|i| args.remove(i)).is_some();
    let (json, tsv, all, no_base) = (flag(&mut args, "--json"), flag(&mut args, "--tsv"), flag(&mut args, "--all"), flag(&mut args, "--no-base"));
    let home = Path::new(&home);
    let mod_dir = home.join("mod");
    let mut notes = Vec::new();

    let mut profiles = Profile::list(&home.join("profiles"));
    profiles.sort_by(|a, b| a.dir.cmp(&b.dir));
    let mut order: Option<Vec<String>> = None;
    let mut from = String::from("every package in mod/, name order (no profile has active mods), user_map last");
    for p in &profiles {
        let dir_name = p.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if want.as_ref().is_some_and(|w| *w != dir_name) {
            continue;
        }
        if let Ok(m) = p.active_mods()
            && !m.is_empty()
        {
            order = Some(m.into_iter().map(|(id, name)| format!("{id}|{name}")).collect());
            from = format!("active_mods of profile {dir_name}");
            break;
        }
    }
    notes.push(format!("load order from: {from}"));

    let version = take(&mut args, "--game-version").unwrap_or_else(|| "1.62.2.2".to_string());
    let mut problems = Vec::new();
    let vfs = if no_base {
        None
    } else {
        match Vfs::open(&c.game) {
            Ok(v) => Some(v),
            Err(e) => {
                problems.push(format!("base archives not read ({}): {e:#}", c.game.display()));
                None
            }
        }
    };
    // Installed DLC = the `dlc_*.scs` archives of the game folder; unknown without them.
    let dlc: Option<Vec<String>> = vfs.as_ref().map(|v| v.archive_names().into_iter().filter(|n| n.starts_with("dlc_")).map(|n| n.trim_end_matches(".scs").to_string()).collect());
    let opts = mod_conflicts::ModOpts { game_version: &version, installed_dlc: dlc.as_deref() };
    let (mut layers, not_mounted, p) = mod_conflicts::mod_layers(&mod_dir, order.as_deref(), &opts);
    problems.extend(p);
    if let Some(v) = &vfs {
        let (base, p) = mod_conflicts::base_layers(&c.game, v);
        layers.extend(base);
        problems.extend(p);
    }
    let mut r = mod_conflicts::analyze(&layers, !all);
    r.not_mounted = not_mounted;
    r.problems.extend(problems);
    if json {
        print!("{}", r.to_json());
    } else if tsv {
        print!("{}", r.to_tsv());
    } else {
        for n in &notes {
            println!("{n}");
        }
        print!("{}", r.summary(50));
    }
    Ok(())
}
