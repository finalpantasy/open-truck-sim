//! Where OTS keeps its caches (cooked store, sector cache, lane graph) when no flag names a folder.
//!
//! Order: `OTS_CACHE_ROOT` if set; else `A:/dev/cache` if that folder exists (the development PC, whose
//! caches are shared by every tool and test); else `%LOCALAPPDATA%/OpenTruckSim/cache`; else `cache` in
//! the working folder.
//! Not a file format reader, so no public format source applies.

use std::path::{Path, PathBuf};

/// The development PC's shared cache folder, used only when it exists.
const DEV_ROOT: &str = "A:/dev/cache";

/// The cache root folder (see the module doc for the order).
pub fn root() -> PathBuf {
    pick(std::env::var_os("OTS_CACHE_ROOT").map(PathBuf::from), Path::new(DEV_ROOT).is_dir(), std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
}

/// A named cache folder under [`root`], for example `dir("wts-world")`.
pub fn dir(name: &str) -> PathBuf {
    root().join(name)
}

fn pick(env_root: Option<PathBuf>, dev_exists: bool, local_app_data: Option<PathBuf>) -> PathBuf {
    if let Some(r) = env_root.filter(|r| !r.as_os_str().is_empty()) {
        return r;
    }
    if dev_exists {
        return PathBuf::from(DEV_ROOT);
    }
    match local_app_data.filter(|p| !p.as_os_str().is_empty()) {
        Some(p) => p.join("OpenTruckSim").join("cache"),
        None => PathBuf::from("cache"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_root_wins() {
        assert_eq!(pick(Some("D:/c".into()), true, Some("C:/l".into())), PathBuf::from("D:/c"));
    }

    #[test]
    fn empty_env_root_is_ignored() {
        assert_eq!(pick(Some("".into()), true, None), PathBuf::from(DEV_ROOT));
    }

    #[test]
    fn dev_root_when_it_exists() {
        assert_eq!(pick(None, true, Some("C:/l".into())), PathBuf::from(DEV_ROOT));
    }

    #[test]
    fn local_app_data_on_other_pcs() {
        assert_eq!(pick(None, false, Some("C:/l".into())), Path::new("C:/l").join("OpenTruckSim").join("cache"));
    }

    #[test]
    fn working_folder_last() {
        assert_eq!(pick(None, false, None), PathBuf::from("cache"));
    }
}
