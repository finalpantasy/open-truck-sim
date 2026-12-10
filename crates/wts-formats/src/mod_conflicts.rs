//! Load-order and conflict report for mods: which source provides each file path and each def unit
//! (`unit_type : name`), and which one wins. Report only: nothing here changes what the game mounts.
//!
//! Format sources (public): the SCS modding wiki pages "Mod manager" (packages are `.scs` HashFS or
//! `.zip` archives or loose folders with a `manifest.sii`; a mod higher in the list overrides one lower)
//! and "Game file system" (a path is provided by the highest-priority mounted package that holds it;
//! paths are hashed as written, so they compare case-sensitively); unit syntax from "Unit (sii) format".
//!
//! Resolution rule (specs/mod-loading.md 6.2-6.4, 6.9): the mod list is walked from the first entry; the
//! first mounted mod gets priority 1001, each next one the previous plus 1; a file lookup takes the highest
//! priority first, so the LAST entry of `active_mods` wins a conflict between two mods. Mods mount after
//! (and so over) the base archives (6.5; whether every stock device sits below 1001 is open rule M-3).
//! The base archives keep the order `Vfs::archive_names` gives (DLC over base, later names first), read
//! from the `Vfs` itself. Entries not installed or flagged incompatible (5.1, 4) are skipped and listed as
//! not mounted. With no profile list every installed package mounts in name order, `user_map` last (6.9).
//!
//! A def unit is live only if it sits in the winning copy of its file: a file replaced wholesale by a
//! higher source hides the lower copy's units, so those are not unit conflicts (the file conflict already
//! names them). A unit defined in two different live files is a unit conflict; the game's own rule for that
//! case is not specified, so the winner shown is the source with the higher mount priority.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;

use crate::modpack::Package;
use crate::sii;
use crate::vfs::Vfs;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Mod,
    Base,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::Mod => "mod",
            Kind::Base => "base",
        }
    }
}

/// One mounted source: a mod package or a base archive, with every path it holds.
pub struct Layer {
    pub name: String,
    pub kind: Kind,
    pub pkg: Package,
    pub files: Vec<String>,
    /// Mount priority of a mod (1001 for the first mounted); None for base archives.
    pub priority: Option<i32>,
}

impl Layer {
    pub fn open(name: &str, kind: Kind, path: &Path) -> Result<Layer> {
        let pkg = Package::open(path)?;
        let files = pkg.list()?.into_iter().map(|f| f.trim_start_matches('/').to_string()).collect();
        Ok(Layer { name: name.to_string(), kind, pkg, files, priority: None })
    }
}

/// The base archives of a game folder, in the effective order of `vfs` (highest priority first).
/// An archive that cannot be listed is named in the second value.
pub fn base_layers(game: &Path, vfs: &Vfs) -> (Vec<Layer>, Vec<String>) {
    let (mut layers, mut problems) = (Vec::new(), Vec::new());
    for n in vfs.archive_names() {
        match Layer::open(n, Kind::Base, &game.join(n)) {
            Ok(l) => layers.push(l),
            Err(e) => problems.push(format!("{n}: {e:#}")),
        }
    }
    (layers, problems)
}

/// What decides whether a mod is mounted.
pub struct ModOpts<'a> {
    /// The game build string `compatible_versions[]` is matched against.
    pub game_version: &'a str,
    /// Installed DLC package names (`dlc_north`); None = unknown, `dlc_dependencies[]` is not checked.
    pub installed_dlc: Option<&'a [String]>,
}

/// The mod layers, highest priority first. `active` is the `active_mods[]` entries in file order
/// (`package|display`, or bare package names); None means no profile list (name order, `user_map` last).
/// Also returns the entries not mounted with the reason, and packages that could not be read.
pub fn mod_layers(mod_dir: &Path, active: Option<&[String]>, opts: &ModOpts) -> (Vec<Layer>, Vec<(String, String)>, Vec<String>) {
    let found = crate::modpack::scan(mod_dir);
    let names: Vec<String> = match active {
        Some(a) => crate::modpack::parse_active_mods(a).into_iter().map(|(p, _)| p).collect(),
        None => crate::modpack::no_list_order(found.iter().map(|m| m.id.clone()).collect()),
    };
    let (mut layers, mut skipped, mut problems) = (Vec::new(), Vec::new(), Vec::new());
    let mut mounted: Vec<(&crate::modpack::ModPackage, Layer)> = Vec::new();
    for id in &names {
        let Some(m) = found.iter().find(|m| &m.id == id) else {
            skipped.push((id.clone(), "not installed".to_string()));
            continue;
        };
        if let Some(why) = crate::modpack::incompatible(m, opts.game_version, opts.installed_dlc) {
            skipped.push((id.clone(), why));
            continue;
        }
        match Layer::open(&m.id, Kind::Mod, &m.path) {
            Ok(l) => mounted.push((m, l)),
            Err(e) => problems.push(format!("{id}: {e:#}")),
        }
    }
    let prio = crate::modpack::priorities(mounted.len());
    for ((_, mut l), p) in mounted.into_iter().zip(prio) {
        l.priority = Some(p);
        layers.push(l);
    }
    layers.reverse(); // highest priority (the last mounted) first
    (layers, skipped, problems)
}

pub struct FileConflict {
    pub path: String,
    /// Source names, winner first.
    pub sources: Vec<String>,
}

pub struct UnitConflict {
    /// `unit_type : name`.
    pub unit: String,
    /// (source, file path), winner first.
    pub sources: Vec<(String, String)>,
}

#[derive(Default)]
pub struct Report {
    /// (source, kind, file count), highest priority first.
    pub order: Vec<(String, Kind, usize)>,
    pub files: Vec<FileConflict>,
    pub units: Vec<UnitConflict>,
    /// Listed mods that are not mounted, with the reason (not installed, incompatible).
    pub not_mounted: Vec<(String, String)>,
    /// Priority of each order row (mods only).
    pub priorities: Vec<Option<i32>>,
    /// Packages that were listed but could not be read, and files that did not parse.
    pub problems: Vec<String>,
}

/// Units of one file in one layer; `@include` is resolved inside the same package.
fn units_of(l: &Layer, path: &str) -> Vec<sii::Unit> {
    let Ok(bytes) = l.pkg.read(path) else { return Vec::new() };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let base = path.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    sii::parse(text.trim_start_matches('\u{feff}'), &mut |inc| {
        let target = match inc.strip_prefix('/') {
            Some(a) => a.to_string(),
            None => format!("{base}/{inc}"),
        };
        l.pkg.read(&target).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
    })
}

/// Builds the report. `layers` is highest priority first. With `mods_only`, a conflict is kept only if
/// at least one mod takes part (base archives overlap each other by design).
pub fn analyze(layers: &[Layer], mods_only: bool) -> Report {
    let mut r = Report { order: layers.iter().map(|l| (l.name.clone(), l.kind, l.files.len())).collect(), priorities: layers.iter().map(|l| l.priority).collect(), ..Default::default() };
    let mut by_path: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, l) in layers.iter().enumerate() {
        for f in &l.files {
            if f == "manifest.sii" {
                continue; // package metadata, never mounted content
            }
            by_path.entry(f.as_str()).or_default().push(i);
        }
    }
    let has_mod = |idx: &[usize]| idx.iter().any(|&i| layers[i].kind == Kind::Mod);
    for (path, idx) in &by_path {
        if idx.len() > 1 && (!mods_only || has_mod(idx)) {
            r.files.push(FileConflict { path: path.to_string(), sources: idx.iter().map(|&i| layers[i].name.clone()).collect() });
        }
    }
    // Live def files: the winning copy of each `def/**.sii` (manifests and includes-only files hold no units of their own worth naming).
    let mut defs: BTreeMap<String, Vec<(usize, &str)>> = BTreeMap::new();
    for (path, idx) in &by_path {
        if path.starts_with("def/") && path.ends_with(".sii") {
            let w = idx[0];
            for u in units_of(&layers[w], path) {
                defs.entry(format!("{} : {}", u.kind, u.name)).or_default().push((w, path));
            }
        }
    }
    for (unit, mut at) in defs {
        at.dedup(); // the same unit twice in one file counts once
        let idx: Vec<usize> = at.iter().map(|a| a.0).collect();
        if at.len() > 1 && (!mods_only || has_mod(&idx)) {
            at.sort_by_key(|&(i, p)| (i, p));
            r.units.push(UnitConflict { unit, sources: at.iter().map(|&(i, p)| (layers[i].name.clone(), p.to_string())).collect() });
        }
    }
    r
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

impl Report {
    /// Tab-separated, one row per line, sorted: `order`, `file` and `unit` rows. The first source in a row is the winner.
    pub fn to_tsv(&self) -> String {
        let mut s = String::from("row\tkey\twinner\tshadowed\n");
        for (i, (n, k, c)) in self.order.iter().enumerate() {
            let pr = self.priorities.get(i).copied().flatten().map_or(String::new(), |p| format!(" priority {p}"));
            let _ = writeln!(s, "order\t{}\t{n}\t{} {c} files{pr}", i + 1, k.word());
        }
        for f in &self.files {
            let _ = writeln!(s, "file\t{}\t{}\t{}", f.path, f.sources[0], f.sources[1..].join(","));
        }
        for u in &self.units {
            let rest: Vec<String> = u.sources[1..].iter().map(|(n, p)| format!("{n}:{p}")).collect();
            let _ = writeln!(s, "unit\t{}\t{}:{}\t{}", u.unit, u.sources[0].0, u.sources[0].1, rest.join(","));
        }
        for (n, why) in &self.not_mounted {
            let _ = writeln!(s, "not_mounted\t{n}\t{why}\t");
        }
        for p in &self.problems {
            let _ = writeln!(s, "problem\t{p}\t\t");
        }
        s
    }

    pub fn to_json(&self) -> String {
        let arr = |v: Vec<String>| format!("[{}]", v.join(","));
        let order = self.order.iter().map(|(n, k, c)| format!("{{\"name\":{},\"kind\":\"{}\",\"files\":{c}}}", json_str(n), k.word())).collect();
        let files = self.files.iter().map(|f| format!("{{\"path\":{},\"winner\":{},\"shadowed\":{}}}", json_str(&f.path), json_str(&f.sources[0]), arr(f.sources[1..].iter().map(|s| json_str(s)).collect()))).collect();
        let src = |(n, p): &(String, String)| format!("{{\"source\":{},\"file\":{}}}", json_str(n), json_str(p));
        let units = self.units.iter().map(|u| format!("{{\"unit\":{},\"winner\":{},\"shadowed\":{}}}", json_str(&u.unit), src(&u.sources[0]), arr(u.sources[1..].iter().map(src).collect()))).collect();
        let problems = self.problems.iter().map(|p| json_str(p)).collect();
        let nm = self.not_mounted.iter().map(|(n, w)| format!("{{\"name\":{},\"reason\":{}}}", json_str(n), json_str(w))).collect();
        format!("{{\"order\":{},\"file_conflicts\":{},\"unit_conflicts\":{},\"not_mounted\":{},\"problems\":{}}}\n", arr(order), arr(files), arr(units), arr(nm), arr(problems))
    }

    /// For people: the order, then who wins most, then each conflict (capped at `cap` lines per list).
    pub fn summary(&self, cap: usize) -> String {
        let mut s = String::from("Mount order (first wins):\n");
        for (i, (n, k, c)) in self.order.iter().enumerate() {
            let pr = self.priorities.get(i).copied().flatten().map_or(String::new(), |p| format!(", priority {p}"));
            let _ = writeln!(s, "  {:>2}. {n} ({}, {c} files{pr})", i + 1, k.word());
        }
        let mut wins: BTreeMap<&str, usize> = BTreeMap::new();
        for f in &self.files {
            *wins.entry(&f.sources[0]).or_default() += 1;
        }
        let _ = writeln!(s, "File paths in more than one source: {}", self.files.len());
        for (n, c) in &wins {
            let _ = writeln!(s, "  {n} wins {c}");
        }
        for f in self.files.iter().take(cap) {
            let _ = writeln!(s, "  {}: {} over {}", f.path, f.sources[0], f.sources[1..].join(", "));
        }
        if self.files.len() > cap {
            let _ = writeln!(s, "  ... {} more (use --tsv or --json for all)", self.files.len() - cap);
        }
        let _ = writeln!(s, "Def units defined in more than one live file: {}", self.units.len());
        for u in self.units.iter().take(cap) {
            let rest: Vec<String> = u.sources[1..].iter().map(|(n, p)| format!("{n} {p}")).collect();
            let _ = writeln!(s, "  {}: {} {} over {}", u.unit, u.sources[0].0, u.sources[0].1, rest.join(", "));
        }
        if self.units.len() > cap {
            let _ = writeln!(s, "  ... {} more", self.units.len() - cap);
        }
        for (n, why) in &self.not_mounted {
            let _ = writeln!(s, "not mounted: {n}: {why}");
        }
        for p in &self.problems {
            let _ = writeln!(s, "problem: {p}");
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zip with stored entries, written by hand (same layout the modpack tests use).
    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in files {
            let local = out.len() as u32;
            let size = (data.len() as u32).to_le_bytes();
            let name_len = (name.len() as u16).to_le_bytes();
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&[0; 14]);
            out.extend_from_slice(&size);
            out.extend_from_slice(&size);
            out.extend_from_slice(&name_len);
            out.extend_from_slice(&[0; 2]);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);
            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&[0; 16]);
            central.extend_from_slice(&size);
            central.extend_from_slice(&size);
            central.extend_from_slice(&name_len);
            central.extend_from_slice(&[0; 12]);
            central.extend_from_slice(&local.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let at = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&[0; 2]);
        out
    }

    fn manifest(name: &str) -> Vec<u8> {
        format!("SiiNunit\n{{\nmod_package : .p\n{{\n display_name: \"{name}\"\n}}\n}}\n").into_bytes()
    }

    fn unit_file(units: &[(&str, &str, &str)]) -> Vec<u8> {
        let mut s = String::from("SiiNunit\n{\n");
        for (k, n, v) in units {
            s += &format!("{k} : {n}\n{{\n value: {v}\n}}\n");
        }
        s += "}\n";
        s.into_bytes()
    }

    /// Mods in a temp folder: a zip ("alpha"), a loose folder ("beta") and a second zip ("gamma", no clash).
    fn fixture(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ots-modc-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("beta/def/world")).unwrap();
        std::fs::create_dir_all(dir.join("beta/material")).unwrap();
        let alpha = zip(&[
            ("manifest.sii", &manifest("Alpha")),
            ("def/world/road_look.alpha.sii", &unit_file(&[("road_look_data", "road_look.shared", "1"), ("road_look_data", "road_look.only_alpha", "2")])),
            ("def/world/same.sii", &unit_file(&[("model_def", "model.same", "alpha")])),
            ("material/wall.mat", b"alpha wall"),
            ("sound/a.txt", b"x"),
        ]);
        std::fs::write(dir.join("alpha.zip"), alpha).unwrap();
        std::fs::write(dir.join("beta/manifest.sii"), manifest("Beta")).unwrap();
        // Same unit under a different file name: a unit conflict with alpha. Same path as alpha's same.sii: a file conflict.
        std::fs::write(dir.join("beta/def/world/road_look.beta.sii"), unit_file(&[("road_look_data", "road_look.shared", "9")])).unwrap();
        std::fs::write(dir.join("beta/def/world/same.sii"), unit_file(&[("model_def", "model.same", "beta")])).unwrap();
        std::fs::write(dir.join("beta/material/wall.mat"), b"beta wall").unwrap();
        std::fs::write(dir.join("gamma.zip"), zip(&[("manifest.sii", &manifest("Gamma")), ("sound/g.txt", b"g")])).unwrap();
        dir
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }


    const OPTS: ModOpts = ModOpts { game_version: "1.62.2.2", installed_dlc: None };

    fn layers_of(dir: &Path, order: &[&str]) -> Vec<Layer> {
        let (l, skipped, problems) = mod_layers(dir, Some(&ids(order)), &OPTS);
        assert!(skipped.is_empty() && problems.is_empty(), "{skipped:?} {problems:?}");
        l
    }

    /// mod-loading.md 6.3, 6.4: the LAST active_mods entry wins; priorities count up from 1001.
    #[test]
    fn rule_6_4_last_entry_wins_files_and_units() {
        let dir = fixture("a");
        let layers = layers_of(&dir, &["alpha", "beta", "gamma"]);
        assert_eq!(layers.iter().map(|l| (l.name.as_str(), l.priority)).collect::<Vec<_>>(), [("gamma", Some(1003)), ("beta", Some(1002)), ("alpha", Some(1001))]);
        let r = analyze(&layers, true);
        let files: Vec<(&str, &str)> = r.files.iter().map(|f| (f.path.as_str(), f.sources[0].as_str())).collect();
        assert_eq!(files, [("def/world/same.sii", "beta"), ("material/wall.mat", "beta")]);
        assert_eq!(r.files[0].sources, ["beta", "alpha"]);
        // `model.same` sits in one live file (beta's copy hides alpha's), so only `shared` is a unit conflict.
        assert_eq!(r.units.len(), 1);
        assert_eq!(r.units[0].unit, "road_look_data : road_look.shared");
        assert_eq!(r.units[0].sources[0], ("beta".to_string(), "def/world/road_look.beta.sii".to_string()));
        assert_eq!(r.units[0].sources[1], ("alpha".to_string(), "def/world/road_look.alpha.sii".to_string()));
        // Reversing the list flips every winner.
        let r2 = analyze(&layers_of(&dir, &["gamma", "beta", "alpha"]), true);
        assert!(r2.files.iter().all(|f| f.sources[0] == "alpha"));
        assert_eq!(r2.units[0].sources[0].0, "alpha");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn output_is_sorted_and_repeatable() {
        let dir = fixture("b");
        let layers = layers_of(&dir, &["alpha", "beta", "gamma"]);
        let (a, b) = (analyze(&layers, true), analyze(&layers, true));
        assert_eq!(a.to_tsv(), b.to_tsv());
        assert_eq!(a.to_json(), b.to_json());
        let tsv = a.to_tsv();
        assert!(tsv.contains("order\t1\tgamma\tmod 2 files priority 1003\n"), "{tsv}");
        assert!(tsv.contains("file\tdef/world/same.sii\tbeta\talpha\n"), "{tsv}");
        assert!(tsv.contains("unit\troad_look_data : road_look.shared\tbeta:def/world/road_look.beta.sii\talpha:def/world/road_look.alpha.sii\n"), "{tsv}");
        let paths: Vec<&str> = a.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.windows(2).all(|w| w[0] < w[1]));
        assert!(a.to_json().starts_with("{\"order\":[{\"name\":\"gamma\",\"kind\":\"mod\",\"files\":2}"));
        assert!(a.summary(10).contains("beta wins 2"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// mod-loading.md 6.2, 5.1.4, 4: uninstalled and incompatible entries are skipped and named; 6.9: no list = name order.
    #[test]
    fn rule_6_2_skipped_entries_and_6_9_no_list() {
        let dir = fixture("c");
        std::fs::write(dir.join("old.zip"), zip(&[("manifest.sii", b"SiiNunit\n{\nmod_package : .p\n{\n compatible_versions[]: \"1.50.*\"\n dlc_dependencies[]: \"dlc_x\"\n}\n}\n")])).unwrap();
        let dlc = vec!["dlc_nm".to_string()];
        let (layers, skipped, _) = mod_layers(&dir, Some(&ids(&["alpha|Alpha", "ghost|Ghost", "old", "alpha|dup"])), &ModOpts { game_version: "1.62.2.2", installed_dlc: Some(&dlc) });
        assert_eq!(layers.len(), 1);
        assert_eq!(skipped[0], ("ghost".to_string(), "not installed".to_string()));
        assert!(skipped[1].1.contains("1.50.*"), "{skipped:?}");
        let (none, _, _) = mod_layers(&dir, None, &OPTS);
        // name order alpha, beta, gamma, old; old is incompatible (1.50.*) and skipped; the last mounted has the top priority
        assert_eq!(none.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["gamma", "beta", "alpha"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The report's winner for a path agrees with what the game's `Vfs::mount_dir` reads for the same
    /// folders when the later mounted folder is the higher-priority mod. `mount_dir` puts the newest
    /// mount first, which is the same direction the spec gives (last entry wins), so no runtime change is needed.
    #[test]
    fn winner_agrees_with_vfs() {
        let dir = fixture("d");
        let top = dir.join("top");
        std::fs::create_dir_all(top.join("material")).unwrap();
        std::fs::write(top.join("material/wall.mat"), b"top wall").unwrap();
        std::fs::write(top.join("manifest.sii"), manifest("Top")).unwrap();
        let mut vfs = Vfs::loose_only();
        vfs.mount_dir(&dir.join("beta")); // listed first = mounted first = lower priority
        vfs.mount_dir(&top);
        let layers = layers_of(&dir, &["beta", "top"]);
        let r = analyze(&layers, true);
        for f in &r.files {
            let winner = layers.iter().find(|l| l.name == f.sources[0]).unwrap();
            let dir_of = match &winner.pkg {
                Package::Folder(d) => d.clone(),
                _ => panic!("folder expected"),
            };
            assert_eq!(vfs.read(&f.path).unwrap(), std::fs::read(dir_of.join(&f.path)).unwrap(), "{}", f.path);
        }
        assert!(r.files.iter().any(|f| f.path == "material/wall.mat" && f.sources[0] == "top"));
        assert_eq!(vfs.read("material/wall.mat").unwrap(), b"top wall");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
