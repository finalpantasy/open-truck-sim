//! Mod packages in a profile home's `mod/` folder, for the mod manager: the `manifest.sii` of each
//! `.scs` (HashFS or zip), `.zip` or loose folder, plus the files it names (icon, description).
//!
//! Format sources (public): the SCS modding wiki pages "Mod manager" (`mod_package` fields) and
//! "Game file system"; the zip layout from PKWARE's APPNOTE (central directory only, no zip64).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use memmap2::Mmap;

use crate::sii;
use crate::vfs::Vfs;

/// One entry of the mod folder.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModPackage {
    /// File name without extension (or folder name): what `profile.sii` calls it.
    pub id: String,
    pub path: PathBuf,
    /// `display_name`, or the id when there is no manifest.
    pub name: String,
    pub author: String,
    pub version: String,
    pub categories: Vec<String>,
    /// File names inside the package.
    pub icon: String,
    pub description_file: String,
    /// `compatible_versions[]` as written; empty = compatible with every game version.
    pub compatible_versions: Vec<String>,
    /// `dlc_dependencies[]`: DLC package names without extension.
    pub dlc_dependencies: Vec<String>,
}

/// An opened package to read its files from.
pub enum Package {
    Folder(PathBuf),
    Zip(Mmap),
    HashFs(Box<Vfs>),
}

fn le16(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}
fn le32(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// Most a single file read from a package may unpack to (icons and texts are far smaller).
const MAX_FILE: usize = 16 << 20;

/// One file of a zip archive, by its name in the central directory.
fn zip_read(b: &[u8], name: &str) -> Result<Vec<u8>> {
    let bad = || anyhow!("damaged zip");
    let last = b.len().checked_sub(22).ok_or_else(bad)?;
    let end = (last.saturating_sub(0xFFFF)..=last).rev().find(|&i| b[i..i + 4] == *b"PK\x05\x06").ok_or_else(bad)?;
    let count = le16(b, end + 10).ok_or_else(bad)?;
    let mut at = le32(b, end + 16).ok_or_else(bad)?;
    for _ in 0..count {
        ensure!(b.get(at..at + 4) == Some(&b"PK\x01\x02"[..]), "damaged zip");
        let method = le16(b, at + 10).ok_or_else(bad)?;
        let packed = le32(b, at + 20).ok_or_else(bad)?;
        let size = le32(b, at + 24).ok_or_else(bad)?;
        let name_len = le16(b, at + 28).ok_or_else(bad)?;
        let skip = le16(b, at + 30).ok_or_else(bad)? + le16(b, at + 32).ok_or_else(bad)?;
        let local = le32(b, at + 42).ok_or_else(bad)?;
        let entry = b.get(at + 46..at + 46 + name_len).ok_or_else(bad)?;
        // Windows PowerShell writes `\` in entry names; the game accepts both.
        if entry.len() == name.len() && entry.iter().zip(name.bytes()).all(|(&a, c)| a == c || (a == b'\\' && c == b'/')) {
            ensure!(size <= MAX_FILE, "{name}: too large");
            let data = local + 30 + le16(b, local + 26).ok_or_else(bad)? + le16(b, local + 28).ok_or_else(bad)?;
            let raw = b.get(data..data + packed).ok_or_else(bad)?;
            return match method {
                0 => Ok(raw.to_vec()),
                8 => {
                    use std::io::Read;
                    let mut out = Vec::with_capacity(size);
                    flate2::read::DeflateDecoder::new(raw).take(MAX_FILE as u64).read_to_end(&mut out)?;
                    Ok(out)
                }
                m => bail!("zip method {m} is not supported"),
            };
        }
        at += 46 + name_len + skip;
    }
    bail!("{name}: not in the package")
}

/// Every file name in a zip central directory (directory entries skipped), `\` turned into `/`.
pub fn zip_names(b: &[u8]) -> Result<Vec<String>> {
    let bad = || anyhow!("damaged zip");
    let last = b.len().checked_sub(22).ok_or_else(bad)?;
    let end = (last.saturating_sub(0xFFFF)..=last).rev().find(|&i| b[i..i + 4] == *b"PK\x05\x06").ok_or_else(bad)?;
    let count = le16(b, end + 10).ok_or_else(bad)?;
    let mut at = le32(b, end + 16).ok_or_else(bad)?;
    let mut out = Vec::new();
    for _ in 0..count {
        ensure!(b.get(at..at + 4) == Some(&b"PK\x01\x02"[..]), "damaged zip");
        let name_len = le16(b, at + 28).ok_or_else(bad)?;
        let skip = le16(b, at + 30).ok_or_else(bad)? + le16(b, at + 32).ok_or_else(bad)?;
        let entry = b.get(at + 46..at + 46 + name_len).ok_or_else(bad)?;
        let name = String::from_utf8_lossy(entry).replace('\\', "/");
        if !name.ends_with('/') {
            out.push(name);
        }
        at += 46 + name_len + skip;
    }
    Ok(out)
}

/// Files under `dir`, as paths relative to it with `/` separators.
fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        if e.path().is_dir() {
            walk(&e.path(), &path, out);
        } else {
            out.push(path);
        }
    }
}

impl Package {
    /// Every file path in the package (no leading slash), sorted. A HashFS package is walked through
    /// its directory listings, so only files reachable from the root are named.
    pub fn list(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        match self {
            Package::Folder(dir) => walk(dir, "", &mut out),
            Package::Zip(map) => out = zip_names(map)?,
            Package::HashFs(vfs) => {
                let mut stack = vec![String::new()];
                while let Some(d) = stack.pop() {
                    let (files, dirs) = vfs.list(&d);
                    for f in files {
                        out.push(if d.is_empty() { f } else { format!("{d}/{f}") });
                    }
                    for s in dirs {
                        stack.push(if d.is_empty() { s } else { format!("{d}/{s}") });
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    pub fn open(path: &Path) -> Result<Package> {
        if path.is_dir() {
            return Ok(Package::Folder(path.to_path_buf()));
        }
        let file = std::fs::File::open(path).with_context(|| path.display().to_string())?;
        // Safety: the mod file is only read, and not expected to change while the screen is open.
        let map = unsafe { Mmap::map(&file) }?;
        if map.starts_with(b"SCS#") {
            return Ok(Package::HashFs(Box::new(Vfs::open_archive(path)?)));
        }
        Ok(Package::Zip(map))
    }

    /// A file by its path inside the package (`manifest.sii`, `icon.jpg`).
    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let name = name.trim_start_matches('/');
        match self {
            Package::Folder(dir) => {
                ensure!(!name.split(['/', '\\']).any(|p| p == ".."), "{name}: leaves the package");
                let p = dir.join(name);
                std::fs::read(&p).with_context(|| p.display().to_string())
            }
            Package::Zip(map) => zip_read(map, name),
            Package::HashFs(vfs) => vfs.read(&format!("/{name}")),
        }
    }
}

/// Fills the fields a manifest gives; the rest keeps its value.
fn apply_manifest(m: &mut ModPackage, text: &str) {
    for u in sii::parse(text, &mut |_| None) {
        if u.kind != "mod_package" {
            continue;
        }
        let get = |k: &str| u.get(k).map(|v| v.trim_matches('"').to_string()).filter(|v| !v.is_empty());
        if let Some(v) = get("display_name") {
            m.name = v;
        }
        m.author = get("author").unwrap_or_default();
        m.version = get("package_version").unwrap_or_default();
        m.icon = get("icon").unwrap_or_default();
        // Only a `.txt` description is accepted (mod-loading.md 4).
        m.description_file = get("description_file").filter(|d| d.to_ascii_lowercase().ends_with(".txt")).unwrap_or_default();
        m.categories = valid_categories(u.all("category").map(|v| v.trim_matches('"')));
        m.compatible_versions = u.all("compatible_versions").map(|v| v.trim_matches('"').to_string()).collect();
        m.dlc_dependencies = u.all("dlc_dependencies").map(|v| v.trim_matches('"').to_string()).collect();
    }
}

/// Category names the manager knows (mod-loading.md 4; the list is the wiki's, game file values open M-4).
pub const CATEGORIES: &[&str] = &[
    "truck", "trailer", "interior", "tuning_parts", "ai_traffic", "sound", "paint_job", "cargo_pack", "map", "ui", "weather_setup", "physics", "graphics", "models", "movers", "walkers", "prefabs", "other",
];

/// Only the first 2 `category[]` entries count; unknown names are dropped; none valid gives `other` (mod-loading.md 4).
pub fn valid_categories<'a>(listed: impl Iterator<Item = &'a str>) -> Vec<String> {
    let v: Vec<String> = listed.take(2).filter(|c| CATEGORIES.contains(c)).map(str::to_string).collect();
    if v.is_empty() { vec!["other".to_string()] } else { v }
}

/// `active_mods[]` entries (`package|display`) as (package, display): split at the first `|`, an entry
/// starting with `|` or empty is dropped, no `|` makes the whole text both, a repeated package is dropped
/// (mod-loading.md 6.1).
pub fn parse_active_mods(entries: &[String]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for e in entries {
        let (pkg, display) = match e.split_once('|') {
            Some((p, d)) => (p, d),
            None => (e.as_str(), e.as_str()),
        };
        if pkg.is_empty() || out.iter().any(|(p, _)| p == pkg) {
            continue;
        }
        out.push((pkg.to_string(), display.to_string()));
    }
    out
}

/// Mount priority of each package in list order: 1001 for the first, then the previous value plus the
/// archives the previous one mounted (1 for a plain package); higher wins (mod-loading.md 6.3, 6.4).
pub fn priorities(count: usize) -> Vec<i32> {
    (0..count).map(|i| 1001 + i as i32).collect()
}

/// Package order with no profile list: ascending plain string compare, `user_map` last (mod-loading.md 6.9).
pub fn no_list_order(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    if let Some(i) = ids.iter().position(|n| n == "user_map") {
        let u = ids.remove(i);
        ids.push(u);
    }
    ids
}

/// One `compatible_versions[]` pattern against the game version (mod-loading.md 5.1.1-3): equal, or
/// `N.M.*` with the star last and after a dot, matching when the version is `N.M` or continues with `.`.
pub fn version_matches(pattern: &str, version: &str) -> bool {
    if pattern == version {
        return true;
    }
    match pattern.find('*') {
        None => false,
        Some(i) if i + 1 == pattern.len() && i > 0 && pattern.as_bytes()[i - 1] == b'.' => {
            let prefix = &pattern[..i - 1];
            version.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        }
        Some(_) => false,
    }
}

/// Why a mod is not mounted, or None when it is. An empty `compatible_versions` is compatible; a
/// `dlc_dependencies` entry that is not installed makes it incompatible (mod-loading.md 5.1.4-5, 4).
/// `installed_dlc` None means the DLC list is unknown and nothing is checked.
pub fn incompatible(m: &ModPackage, game_version: &str, installed_dlc: Option<&[String]>) -> Option<String> {
    if !m.compatible_versions.is_empty() && !m.compatible_versions.iter().any(|p| version_matches(p, game_version)) {
        return Some(format!("incompatible with game version {game_version} (wants {})", m.compatible_versions.join(", ")));
    }
    if let Some(have) = installed_dlc
        && let Some(d) = m.dlc_dependencies.iter().find(|d| !have.contains(d))
    {
        return Some(format!("dependency DLC '{d}' is missing"));
    }
    None
}

const WORKSHOP_PREFIX: &str = "mod_workshop_package.";

/// `mod_workshop_package.` + the published file id as 16 uppercase hex digits (mod-loading.md 2.3).
pub fn workshop_package_name(id: u64) -> String {
    format!("{WORKSHOP_PREFIX}{id:016X}")
}

/// The published file id of a Workshop package name; None for anything else (lowercase hex included).
pub fn parse_workshop_package(name: &str) -> Option<u64> {
    let h = name.strip_prefix(WORKSHOP_PREFIX)?;
    if h.len() != 16 || !h.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)) {
        return None;
    }
    u64::from_str_radix(h, 16).ok()
}

/// Every package of the mod folder, by display name. A package that cannot be read is still listed
/// (under its file name), so the player can see it is there.
pub fn scan(mod_dir: &Path) -> Vec<ModPackage> {
    let Ok(entries) = std::fs::read_dir(mod_dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let path = e.path();
        let ext = path.extension().map(|x| x.to_string_lossy().to_ascii_lowercase());
        if !path.is_dir() && !matches!(ext.as_deref(), Some("scs" | "zip")) {
            continue;
        }
        let stem = if path.is_dir() { path.file_name() } else { path.file_stem() };
        let Some(id) = stem.map(|s| s.to_string_lossy().into_owned()) else { continue };
        let mut m = ModPackage { name: id.clone(), id, path: path.clone(), ..Default::default() };
        if let Ok(bytes) = Package::open(&path).and_then(|p| p.read("manifest.sii")) {
            apply_manifest(&mut m, String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}'));
        }
        out.push(m);
    }
    // A `.scs`/`.zip` beats a folder of the same name (mod-loading.md 2.1).
    let archives: std::collections::HashSet<String> = out.iter().filter(|m| !m.path.is_dir()).map(|m| m.id.clone()).collect();
    out.retain(|m| !m.path.is_dir() || !archives.contains(&m.id));
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zip with stored entries, written by hand.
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

    #[test]
    fn scans_zip_and_folder_mods() {
        let dir = std::env::temp_dir().join(format!("ots-modpack-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("loose")).unwrap();
        let manifest = b"SiiNunit\n{\nmod_package : .p\n{\n display_name: \"Zed Paint\"\n author: \"me\"\n category[]: \"truck\"\n category[]: \"paint_job\"\n icon: \"icon.jpg\"\n}\n}\n";
        std::fs::write(dir.join("z.scs"), zip(&[("manifest.sii", manifest), ("icon.jpg", b"jpg")])).unwrap();
        std::fs::write(dir.join("notes.txt"), b"not a mod").unwrap();
        let mods = scan(&dir);
        assert_eq!(mods.len(), 2);
        assert_eq!((mods[0].id.as_str(), mods[0].name.as_str()), ("loose", "loose"));
        assert_eq!((mods[1].name.as_str(), mods[1].author.as_str()), ("Zed Paint", "me"));
        assert_eq!(mods[1].categories, ["truck", "paint_job"]);
        assert_eq!(Package::open(&mods[1].path).unwrap().read("icon.jpg").unwrap(), b"jpg");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn damaged_zip_is_an_error() {
        assert!(zip_read(b"short", "manifest.sii").is_err());
        assert!(zip_read(&[0u8; 100], "manifest.sii").is_err());
    }

    #[test]
    fn rule_6_1_active_mods_parse() {
        let e = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let got = parse_active_mods(&e(&["a|A name", "", "|x", "b", "a|again", "c|has|bar"]));
        let want: Vec<(String, String)> = [("a", "A name"), ("b", "b"), ("c", "has|bar")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn rule_6_3_priorities_start_at_1001() {
        assert_eq!(priorities(3), [1001, 1002, 1003]);
    }

    #[test]
    fn rule_6_9_no_list_is_name_order_user_map_last() {
        let v = ["user_map", "b", "Z", "a"].iter().map(|s| s.to_string()).collect();
        assert_eq!(no_list_order(v), ["Z", "a", "b", "user_map"]);
    }

    #[test]
    fn rule_2_1_archive_beats_folder_of_same_name() {
        let dir = std::env::temp_dir().join(format!("ots-modpack-dup-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("same")).unwrap();
        std::fs::write(dir.join("same.zip"), zip(&[("manifest.sii", b"SiiNunit\n{\nmod_package : .p\n{\n display_name: \"From zip\"\n}\n}\n")])).unwrap();
        let mods = scan(&dir);
        assert_eq!(mods.len(), 1);
        assert_eq!(mods[0].name, "From zip");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rule_3_4_no_manifest_defaults() {
        let dir = std::env::temp_dir().join(format!("ots-modpack-nomf-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("plain")).unwrap();
        let m = &scan(&dir)[0];
        assert_eq!((m.name.as_str(), m.version.as_str(), m.author.as_str()), ("plain", "", ""));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rule_4_categories_and_description() {
        let cats = |v: &[&str]| valid_categories(v.iter().copied());
        assert_eq!(cats(&["truck", "map", "sound"]), ["truck", "map"]); // only the first 2 count
        assert_eq!(cats(&["bogus", "truck"]), ["truck"]);
        assert_eq!(cats(&["truck", "bogus", "map"]), ["truck"]); // the third is past the limit
        assert_eq!(cats(&["bogus"]), ["other"]);
        assert_eq!(cats(&[]), ["other"]);
        let mut m = ModPackage::default();
        apply_manifest(&mut m, "SiiNunit\n{\nmod_package : .p\n{\n description_file: \"d.md\"\n}\n}\n");
        assert_eq!(m.description_file, "");
        apply_manifest(&mut m, "SiiNunit\n{\nmod_package : .p\n{\n description_file: \"d.txt\"\n}\n}\n");
        assert_eq!(m.description_file, "d.txt");
    }

    #[test]
    fn rule_5_1_version_patterns() {
        assert!(version_matches("1.62.2.2", "1.62.2.2"));
        assert!(version_matches("1.62.*", "1.62"));
        assert!(version_matches("1.62.*", "1.62.2.2"));
        assert!(!version_matches("1.62.*", "1.620"));
        assert!(!version_matches("1.62.*", "1.61.9"));
        assert!(!version_matches("1.*.2", "1.5.2")); // star not last
        assert!(!version_matches("1.62*", "1.62.2")); // star not after a dot
        assert!(!version_matches("1.62.1", "1.62.2"));
    }

    #[test]
    fn rule_5_1_and_4_incompatible_reasons() {
        let mut m = ModPackage { id: "m".into(), ..Default::default() };
        assert_eq!(incompatible(&m, "1.62.2.2", Some(&[])), None); // empty list = compatible
        m.compatible_versions = vec!["1.61.*".into()];
        assert!(incompatible(&m, "1.62.2.2", None).unwrap().contains("1.61.*"));
        m.compatible_versions = vec!["1.61.*".into(), "1.62.*".into()];
        assert_eq!(incompatible(&m, "1.62.2.2", None), None);
        m.dlc_dependencies = vec!["dlc_north".into()];
        assert!(incompatible(&m, "1.62.2.2", Some(&["dlc_nm".to_string()])).unwrap().contains("dlc_north"));
        assert_eq!(incompatible(&m, "1.62.2.2", Some(&["dlc_north".to_string()])), None);
    }

    #[test]
    fn rule_2_3_workshop_package_name() {
        assert_eq!(workshop_package_name(0x1A2B3C), "mod_workshop_package.00000000001A2B3C");
        assert_eq!(parse_workshop_package("mod_workshop_package.00000000001A2B3C"), Some(0x1A2B3C));
        assert_eq!(parse_workshop_package("mod_workshop_package.00000000001a2b3c"), None);
        assert_eq!(parse_workshop_package("mod_workshop_package.1A2B3C"), None);
        assert_eq!(parse_workshop_package("other.00000000001A2B3C"), None);
        let id = 0xFFFF_FFFF_FFFF_FFFFu64;
        assert_eq!(parse_workshop_package(&workshop_package_name(id)), Some(id));
    }
}
